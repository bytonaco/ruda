# Host your own relay

Rudá connects Peers directly when it can. When it can't, traffic goes through a relay, which only forwards encrypted data. By default Rudá uses n0's public relays, which are rate-limited and meant for development and hobby use. Hosting your own gives you a relay with no rate limit that you control.

Two examples, both running the official [`n0computer/iroh-relay`](https://hub.docker.com/r/n0computer/iroh-relay) image:

| File | Use it when |
| --- | --- |
| [docker-compose.yml](docker-compose.yml) | A reverse proxy (Coolify, Traefik, Caddy) already owns ports 80 and 443 and handles TLS. |
| [docker-compose.standalone.yml](docker-compose.standalone.yml) | The relay has the server to itself and gets its own Let's Encrypt certificate. |

You need a domain name (for example `relay.example.com`) with an A record, and an AAAA record if the server has IPv6, pointing at the server.

## Behind a proxy (Coolify)

The proxy terminates TLS and forwards plain HTTP to the relay on port 8080. WebSocket needs no extra setup.

1. Add the DNS record for `relay.example.com`.
2. In Coolify, go to your project and choose **New Resource > Docker Compose Empty**. Paste [docker-compose.yml](docker-compose.yml). To deploy from a Git repository instead, set the compose path to `examples/relay/docker-compose.yml`.
3. Under **Domains** for the `relay` service, enter `https://relay.example.com:8080`. The `:8080` tells the proxy which container port to use.
4. Click **Deploy**. Coolify issues the certificate.
5. Open `https://relay.example.com/`. A simple relay page means it works.

With another proxy, route `relay.example.com` to port 8080 of the `relay` container and forward WebSocket upgrades.

**Limit:** this mode turns QUIC address discovery off, because the relay only enables it with its own TLS and proxies do not forward UDP. The relay still forwards traffic. It does not help Peers learn their public address, which can reduce direct connections. Use the standalone setup if that matters.

## On its own server

```sh
RELAY_HOSTNAME=relay.example.com RELAY_EMAIL=you@example.com \
  docker compose -f docker-compose.standalone.yml up -d
```

- Open TCP 80, TCP 443 and UDP 7842 in the firewall.
- The DNS record must resolve before you start. Let's Encrypt has to reach the server on port 443 to issue the certificate.
- The certificate is kept in the `relay-data` volume and renews on its own.

## Use it in Rudá

In **Settings**, add `https://relay.example.com` to the Relays list. The list is a per-device setting. Leave it empty to use n0's relays.

## Operating it

- **Version:** the image tag is pinned to `v1.6.0`, the version of the `iroh-relay` crate in Cargo.lock. Change both together.
- **Logs:** `docker compose logs -f relay`, or the service's Logs tab in Coolify.
- **Cost:** a relay only carries traffic for Peers that cannot connect directly. Egress is the main cost, so choose a host with generous bandwidth.
- **Access:** the examples let any Peer use the relay. The relay can restrict access with its `access` config section. See the [iroh relay docs](https://docs.iroh.computer/iroh-services/relays/self-hosted).
