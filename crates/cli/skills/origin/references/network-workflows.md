# network: workflows

Written by hand; the commands and flags are in [network.md](network.md).
Read every output with `--output json`. Examples leave out `--project`,
`--zone` and `--region`: they use the profile's, so pass them when the user
works elsewhere. `<…>` is a resource's full name, its service's host in
front of the `name` a command printed; a resource another command made is
named that way, as below.

## Allow a port or ICMP in a security group

Security groups are stateful: a rule that admits a connection admits its
replies too, and what no rule allows is denied. A rule can't be changed;
add one, and remove one only with the user's yes.

1. Find the group. By the name the user knows it by, its `origin:name`
   tag, or through the instance whose traffic it is:

   ```sh
   origin network list-security-groups --output json \
     | jq -r '.securityGroups[] | [.name, .vpc, .tags["origin:name"]] | @tsv'
   origin compute get-instance --instance <instance> --output json | jq -r '.networkInterfaces[]'
   origin network list-security-group-associations --network-interface <network-interface> --output json \
     | jq -r '.securityGroupAssociations[].securityGroup'
   ```

2. Read its rules; a rule that already admits the traffic needs nothing
   more:

   ```sh
   origin network list-security-group-rules --security-group <security-group> --output json \
     | jq -r '.securityGroupRules[] | [.direction, .protocol, .firstPort, .lastPort, (.cidrBlock // .peerSecurityGroup // "same group"), .description] | @tsv'
   ```

3. Add the rule. The peer is the narrowest the user asked for: a range
   with `--cidr-block`, another group of the same VPC with
   `--peer-security-group`, or the group's own members with
   `--same-group true`. `0.0.0.0/0` is anyone over IPv4, `::/0` over IPv6:
   a rule for each when the instances have both.

   ```sh
   # One port: --first-port alone.
   origin network create-security-group-rule --security-group <security-group> \
     --direction INGRESS --protocol TCP --first-port 443 --cidr-block 0.0.0.0/0 --description "HTTPS"
   # A range: --first-port below --last-port.
   origin network create-security-group-rule --security-group <security-group> \
     --direction INGRESS --protocol UDP --first-port 60000 --last-port 61000 --cidr-block 203.0.113.0/24
   # Ping and other ICMP (ICMPv6 for an IPv6 peer); ICMP takes no ports.
   origin network create-security-group-rule --security-group <security-group> \
     --direction INGRESS --protocol ICMP --cidr-block 0.0.0.0/0 --description "ping"
   ```

   Each spelling of a set of ports is the one: `--first-port 22
   --last-port 22` is refused with `INVALID_ARGUMENT`, which names the one
   to use. A rule the group already has, `--description` included, is
   refused with `FAILED_PRECONDITION`.

4. Every instance whose interface is in the group is opened, not only
   the one the user named: tell them which, from
   `origin network list-network-interfaces --output json`
   (`securityGroups`, `instance`).

## Narrow a rule

There is no change in place: add the narrower rule, then delete the
broader one with `origin network delete-security-group-rule --security-group <security-group> --rule <rule> --yes`
once the user agreed to that rule's removal.

## Remove a security group

`origin network delete-security-group` deletes the group with its rules.
It is refused while an association names it, and for a VPC's default
group. Before asking the user, find what is in it:

```sh
origin network list-network-interfaces --output json \
  | jq -r --arg sg <security-group-name> '.networkInterfaces[] | select(.securityGroups | index($sg)) | [.name, .instance] | @tsv'
```

Tell the user the group, its rules and the interfaces in it, and wait for
their yes.

## Public addresses

```sh
origin network list-floating-ips --output json \
  | jq -r '.floatingIps[] | [.name, .address, .networkInterface] | @tsv'
```

A floating IP with no `networkInterface` is associated with nothing and
still charged.

## Connect a VPC to another site

A site-to-site VPN: a **VPN gateway** is the VPC's end, a **customer
gateway** describes the device at the far end, and a **VPN connection** is
the tunnel between them, ended on a floating IP of its own.

Before you create anything, settle with the user:

- the VPC, and the zone for the VPN gateway;
- the IPv4 prefixes behind the far end, 1 to 20. Each must be unique
  across the whole VPC, on any of its VPN connections, and must not overlap
  the VPC's range;
- `IPSEC` or `WIREGUARD`, and the device's public IPv4 address (IPsec needs
  it) or its WireGuard public key (WireGuard needs it);
- the cost: a VPN gateway is free, a VPN connection is billed per hour and
  per GB, plus its floating IP.

1. The VPN gateway. A VPC can have several, so look for one to use first:

   ```sh
   origin network list-vpn-gateways --output json \
     | jq -r '.vpnGateways[] | [.name, .vpc, .state] | @tsv'
   origin network create-vpn-gateway --vpc <vpc> --output json
   ```

2. The customer gateway. Its address, key and port can't be changed: a
   device with new ones is a new customer gateway.

   ```sh
   # IPsec.
   origin network create-customer-gateway --ip-address 203.0.113.7 --output json
   # WireGuard. --ip-address and --wireguard-port, the device's ListenPort,
   # let the gateway start the tunnel too; they can't be added later.
   origin network create-customer-gateway --wireguard-public-key <key> \
     --ip-address 203.0.113.7 --wireguard-port 51820 --output json
   ```

3. A floating IP of the gateway's zone that nothing else holds:

   ```sh
   origin network create-floating-ip --output json
   ```

4. The connection. **Its answer is the only place the preshared key ever
   appears.** `get-vpn-connection`, `list-vpn-connections`, a later
   `get-operation` or `wait-operation`, and a retry with the same
   `--request-id` all answer it empty. So the command's whole output goes
   into a new file that only the user can read, outside any repository, and
   you never print the key:

   ```sh
   # umask: the owner alone reads it. set -C: never overwrite a file, which
   # may hold a key. No --no-wait.
   ( umask 077; set -C; origin network create-vpn-connection \
       --vpn-gateway <vpn-gateway> --customer-gateway <customer-gateway> \
       --floating-ip <floating-ip> --type IPSEC --remote-prefix 198.51.100.0/24 \
       --request-id <uuid> --output json > <key-file> )
   # Everything but the key, then whether the key is there.
   jq 'del(.preSharedKey)' <key-file>
   jq -e '(.preSharedKey // "") != ""' <key-file>
   ```

   - `--type` is `IPSEC` or `WIREGUARD`; repeat `--remote-prefix` for each
     prefix. `--ipsec-profile COMPATIBLE` is for an IPsec device without
     the algorithms of the default, `MODERN`.
   - Don't call the MCP tool `network_create_vpn_connection` or
     `network_rotate_vpn_connection_key`: its answer puts the key into the
     conversation.
   - Tell the user where the file is: they take `preSharedKey` from it into
     their device, and keep or remove the file.

5. The far end's configuration. The device must match the connection's
   type, `generic-ipsec` for `IPSEC` and `wireguard` for `WIREGUARD`:

   ```sh
   origin network render-vpn-connection-config --vpn-connection <vpn-connection> --device generic-ipsec
   ```

   It has placeholders for the keys, `<PRESHARED_KEY>` and, for WireGuard,
   `<WIREGUARD_PRIVATE_KEY>`, the device's own. The user fills them in; you
   don't.

6. Routes. Find the route table of each subnet that has to reach the far
   end, and add a route per remote prefix:

   ```sh
   origin network list-route-table-associations --subnet <subnet> --output json
   origin network list-routes --route-table <route-table> --output json
   origin network create-route --route-table <route-table> \
     --destination 198.51.100.0/24 --vpn-gateway <vpn-gateway>
   ```

   A subnet without an association has no table to add to: create one in
   the VPC (`create-route-table`) and associate it
   (`create-route-table-association`). A table's routes apply to every
   subnet associated with it: tell the user which those are.

7. The tunnel carries nothing until the far end is set up. The far end
   routes the VPC's range into the tunnel, and security groups still decide
   what reaches the instances: allow the remote prefixes as above. Then:

   ```sh
   origin network get-vpn-connection --vpn-connection <vpn-connection> --output json \
     | jq '{tunnelState, lastHandshakeTime}'
   ```

### A lost preshared key

Nothing reads it again. The only way is a new one, which **stops the
previous key at once** and takes the tunnel down until the device has the
new one; on a `WIREGUARD` connection the gateway's public key changes too.
Ask before. After the user's yes, save the answer as for the create, then
render the configuration again:

```sh
( umask 077; set -C; origin network rotate-vpn-connection-key \
    --vpn-connection <vpn-connection> --request-id <uuid> --yes --output json > <new-key-file> )
jq 'del(.preSharedKey)' <new-key-file>
jq -e '(.preSharedKey // "") != ""' <new-key-file>
```

### Change or remove a connection

`update-vpn-connection` changes the remote prefixes (give the whole list),
the IPsec profile and the tags; change the routes to match. The VPN
gateway, the customer gateway, the type and the floating IP are immutable:
another one means a new connection, with a new key, and deleting the old
one, so ask first.

To remove a VPN, each delete with the user's yes: the routes to the VPN
gateway, the connection, then the gateways, which are refused while a
connection or route names them. The floating IP stays allocated, and
charged, until it is released.
