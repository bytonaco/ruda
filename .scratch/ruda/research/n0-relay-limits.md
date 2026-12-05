# Research: n0 public relay limits, regions, and self-hosted relay cost

Ticket: [Research n0 public relay limits and regions](https://github.com/joaotonaco/ruda/issues/19). Researched 2026-12-05. Facts only; no product decision is made here.

Question: what limits apply to n0's free public iroh relays (bandwidth caps, rate-limit behaviour), where are they, how does an endpoint pick its home relay, is the ~1 Mbps ceiling measured in the macOS latency loop a published cap, is there a closer region to Brazil, and what does a self-hosted `iroh-relay` cost at Rudá's bitrates?

Builds on [p2p-transport.md](p2p-transport.md) (relay basics, WebSocket-over-TCP relay transport, self-host setup are not repeated here).

## Versions checked

| Item | Version / date | Source |
|---|---|---|
| `iroh` | 1.6.0 (tag `v1.6.0`) | crate source in local cargo registry, [github v1.6.0](https://github.com/n0-computer/iroh/tree/v1.6.0) |
| `iroh-relay` | 1.6.0 | same |
| n0 pricing | page as of 2026-12-05 | [iroh.computer/pricing](https://iroh.computer/pricing) |
| Shared Relays launch post | 2026-09-08 | [blog: shared-relays](https://iroh.computer/blog/shared-relays) |

## 1. Public relay limits: no published number

- **No numeric cap is published.** The rate-limiting page says public relay limits are "tuned as needed" and are not published; public relays are for development and hobby use ([docs: rate limiting](https://docs.iroh.computer/relays/rate-limiting)). The public-relay page only says traffic is "rate-limited to prevent abuse" and gives no thresholds ([docs: public relays](https://docs.iroh.computer/iroh-services/relays/public)). The pricing page lists Community rate limit as "Variable" and egress as "Variable" ([pricing](https://iroh.computer/pricing)).
- **Limit depends on total load.** "Public relays are rate-limited based on total current unauthenticated traffic" ([blog: shared-relays](https://iroh.computer/blog/shared-relays)). So the effective per-connection rate can change with other users' traffic and over time; the 1.0 post already said relay limits "can change at any time" ([iroh 1.0](https://iroh.computer/blog/v1)).
- **No SLA, latest-version-only support,** and n0 "may block offending IP addresses or users" ([docs: public relays](https://docs.iroh.computer/iroh-services/relays/public)).
- **GitHub.** No issue or discussion publishing public-relay numbers was found. [#4454](https://github.com/n0-computer/iroh/issues/4454) (added the rate-limit notice) links an internal n0 Notion doc "Public relay rate limiting" that is not public. [#2967](https://github.com/n0-computer/iroh/issues/2967) (connection-count limiting) is still open.

## 2. How the relay rate limiter works (source, iroh-relay 1.6.0)

- **What is limited: bytes the relay reads from each client connection** (`Limits::client_rx: Option<ClientRateLimit>`, fields `bytes_per_second: NonZeroU32`, `max_burst_bytes: Option<NonZeroU32>`) ([server.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/server.rs)). Only the client-to-relay (upload) direction is limited; relay-to-client is not.
- **Token bucket.** Refill period 100 ms; if `max_burst_bytes` is unset the bucket size defaults to `bytes_per_second / 10` (i.e. 100 ms worth, effectively no burst) ([server/streams.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/server/streams.rs) `Bucket::from_config`).
- **Behaviour when throttled: backpressure, not drops.** The relay stops reading the client's TCP socket until the bucket refills; "Data is not dropped", the client's writes stall ([docs: rate limiting](https://docs.iroh.computer/relays/rate-limiting)). Over TCP this shows up as growing send-side queueing, which matches the multi-second queueing in the latency loop.
- **Notice to the client.** The relay sends `Status::RateLimited` once per connection; the iroh client logs at `warn`: "The relay is rate-limiting this endpoint; outbound relay traffic is being throttled…" and increments the socket metric `relay_conns_ratelimited` ([protos/relay.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/protos/relay.rs), [socket/transports/relay/actor.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/socket/transports/relay/actor.rs)). Docs say iroh ≥ 1.0.4 gets it; the blog says ≥ 1.1.0 ([docs](https://docs.iroh.computer/relays/rate-limiting), [blog](https://iroh.computer/blog/shared-relays)). Server side counts `bytes_rx_ratelimited_total` / `conns_rx_ratelimited_total` ([server/metrics.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/server/metrics.rs)).
- **Separate drop point on the receive side.** Each destination client has a send queue of `PER_CLIENT_SEND_QUEUE_DEPTH = 512` packets; when full, the relay drops packets and counts `send_packets_dropped` ([protos/relay.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/protos/relay.rs), [server/client.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/server/client.rs)).
- **Self-hosted default: unlimited.** No `[limits.client.rx]` in the TOML means no limiter (test `test_rate_limit_default` in [main.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/main.rs)). The docs' example (1,000,000 B/s, 2,000,000 B burst) is "an example, not a recommended default" ([docs](https://docs.iroh.computer/relays/rate-limiting)). `accept_conn_limit` / `accept_conn_burst` exist but are not enforced ([server.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/server.rs)).

### Per connection vs per endpoint

- An endpoint keeps one relay connection (one TCP/WebSocket) **per relay server**: its home relay (never closed) plus one per other relay it needs, closed when unused ([relay/actor.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/socket/transports/relay/actor.rs) module doc).
- To send to a peer, an endpoint uses **the peer's home relay** (`RelaySendItem.url` = "The home relay of the remote endpoint"), unless it already has a relay connection where it heard from that peer (`active_relay_handle_for_endpoint`) ([relay/actor.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/socket/transports/relay/actor.rs)).
- Consequence (derived from the two points above): the limit is per (endpoint, relay server). A relayed Sharer whose Viewers all share one home relay pushes all Viewer copies through **one** bucket; Viewers on different home relays use separate buckets.

## 3. The ~1 Mbps observation from Brazil

- Latency loop: `use1-1` from Brazil, 0.5 Mbps clean, 1 Mbps delivered 0.86 Mbps, 2 Mbps delivered ~1 Mbps with 5–12 s queueing ([RESULTS.md](../../../prototypes/latency-loop/RESULTS.md)).
- **Not a published cap.** No n0 source gives 1 Mbps (125 KB/s) or any public number (section 1).
- **Consistent with the documented limiter** (stall-not-drop, unbounded TCP queueing). Not consistent with a TCP window limit: the bandwidth-delay product at 8 Mbps × 145 ms is ~145 KB, well within normal TCP windows (derived).
- **Not confirmed as rate limiting.** The prototype installs no `tracing` subscriber (logs in `prototypes/latency-loop/results/*.log` contain only app prints), so the one-time `RateLimited` warn would not have been visible. Confirming needs `RUST_LOG=iroh=warn` or reading the `relay_conns_ratelimited` metric. Because the limit varies with total public traffic, the number will not be stable across runs.
- **Latency.** Observed from the same Mac on 2026-12-05 (ICMP, 4 pings, avg RTT): `use1-1` 145 ms, `euc1-1` 227 ms, `usw1-1` 281 ms, `aps1-1` 426 ms. The loop's ~145 ms "one-way" (Mac → relay → Mac) is one RTT to `use1-1`; two Brazilian peers on `use1-1` would see the same (half RTT each leg). `use1-1` is the closest default relay from this location.

## 4. Regions

- **Defaults in iroh 1.6.0:** `use1-1` (NA east), `usw1-1` (NA west), `euc1-1` (EU), `aps1-1` (Asia-Pacific), all `.relay.n0.iroh.link`. Staging has only `use1-1` and `euc1-1` ([defaults.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/defaults.rs)). FAQ: "US West, US East, Europe Central, and Singapore" ([FAQ](https://docs.iroh.computer/about/faq)); pricing page: "US, EU, and Singapore" ([pricing](https://iroh.computer/pricing)).
- **Observed hosting (DNS + whois, 2026-12-05):** all four resolve to Hetzner Online ranges: `use1-1` 87.99.151.110 (Hetzner, US; Ashburn by name), `usw1-1` 5.78.69.43 (`CLOUD-HIL`, Hillsboro), `euc1-1` 91.99.237.97 (`CLOUD-NBG1`, Nuremberg), `aps1-1` 5.223.65.62 (`CLOUD-SIN`, Singapore). Hetzner lists no South American location ([hetzner.com/cloud](https://www.hetzner.com/cloud)).
- **No South America region** in the public set. Guessed names (`sae1-1`, `euw1-1`, `apn1-1`, `use1-2`) did not resolve.
- **Shared Relays (Pro):** "Four relays across the globe", locations not named ([docs: shared](https://docs.iroh.computer/iroh-services/relays/shared.md)).
- **Dedicated Relays:** "custom regions"; region list only in the dashboard; South America not mentioned; unlisted regions by email to support with peak connections and monthly egress; custom regions may have different egress pricing ([docs: managed](https://docs.iroh.computer/iroh-services/relays/managed.md)).

## 5. How an endpoint picks its home relay (iroh 1.6.0 source)

- **Probes.** `net_report` probes up to `MAX_RELAYS = 5` relays from the relay map with QUIC Address Discovery (QAD, UDP 7842) over IPv4/IPv6, and HTTPS latency probes start 200 ms later as fallback; probes retransmit every 100 ms; probes time out at 3 s, whole report at 5 s ([net_report.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/net_report.rs), [net_report/probes.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/net_report/probes.rs), [net_report/defaults.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/net_report/defaults.rs)). With 4 default relays, all are probed.
- **Choice: lowest latency.** `add_report_history_and_set_preferred_relay` picks the relay with the best latency seen in the last 5 minutes (`MAX_AGE`).
- **Hysteresis.** It keeps the current relay unless the new best is under 2/3 of the current relay's latency (`best_any > old_relay_cur_latency / 3 * 2` → stay).
- **Refresh.** Reports re-run on a 20–26 s random timer (`new_re_stun_timer`, [socket.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh/src/socket.rs)); a full report at least every 5 min (`FULL_REPORT_INTERVAL`).
- **Control.** No bandwidth input to the choice. Restricting the map (`RelayMode::Custom(RelayMap)`) is the only way to steer it ([dedicated infra](https://docs.iroh.computer/deployment/dedicated-infrastructure)).

## 6. n0 paid relays

| Plan | Price | Rate limit | Egress included | Overage | Conns |
|---|---|---|---|---|---|
| Community (public) | $0 | "Variable" | "Variable" | — | "Rate limited" |
| Pro (Shared Relays) | $19/mo | 5 MB/s | 100 GB | $0.09/GB | 10,000, then $0.003/endpoint |
| Dedicated | +$199/mo per region (needs Pro) | Unlimited | 250 GB | $0.09/GB (region-dependent) | 60,000 per relay |
| Enterprise | custom | custom | custom | custom | custom |

Sources: [pricing](https://iroh.computer/pricing), [docs: shared](https://docs.iroh.computer/iroh-services/relays/shared.md), [docs: managed](https://docs.iroh.computer/iroh-services/relays/managed.md), [blog](https://iroh.computer/blog/shared-relays) ("Pro relays throttle traffic once an endpoint reaches 5 MB/s"). Only relayed traffic counts toward egress. "MB/s" is not defined further; read as megabytes it is 40 Mbps per endpoint. Pro has a 30-day free trial.

## 7. Self-hosted relay: bandwidth for Rudá presets

Derived arithmetic. Relay egress ≈ relay ingress ≈ bitrate × number of relayed Viewer copies. 1 Mbps for 1 hour = 0.45 GB.

| Preset | Target / floor (Mbps) | GB/hour per relayed Viewer (target / floor) | 7 relayed Viewers: Mbps, GB/hour (target) |
|---|---|---|---|
| Smooth 1080p60 | 8 / 3 | 3.6 / 1.35 | 56 Mbps, 25.2 GB/h |
| Balanced 1440p30 | 5 / 1.5 | 2.25 / 0.675 | 35 Mbps, 15.75 GB/h |
| Light 720p30 | 1.5 / 0.5 | 0.675 / 0.225 | 10.5 Mbps, 4.7 GB/h |

- Rate control in the loop ran far below target on static content (0.4–0.9 Mbps) ([RESULTS.md](../../../prototypes/latency-loop/RESULTS.md)), so targets are upper bounds.
- Example volume: 100 h/month of Smooth at target to one relayed Viewer = 360 GB; with 7 relayed Viewers = 2.5 TB.
- Against n0 Shared (5 MB/s ≈ 40 Mbps per endpoint, if megabytes): one Sharer at Smooth target to 7 Viewers on the same relay (56 Mbps) would exceed it; Balanced ×7 (35 Mbps) would fit (derived).

### Host pricing (list prices, checked 2026-12-05)

| Host | Smallest fitting plan | Included egress | Overage | South America? |
|---|---|---|---|---|
| Hetzner Cloud | CPX02 1 vCPU/1 GB €6.49 (NBG/FSN), €5.49 (HEL); US CPX11 2 vCPU/2 GB €17.99 | 20 TB (EU), 1 TB (US CPX11), 0.5 TB (SIN CPX02) | €1 ($1.20)/TB | No |
| Fly.io | shared-cpu-1x 256 MB $2.19/mo (iad) + $2/mo dedicated IPv4 | none (Free plan: $5 usage credit) | $0.02/GB NA/EU, **$0.04/GB South America**, $0.12/GB Africa/India | Yes, `gru` (São Paulo) |
| DigitalOcean | $4/mo 1 vCPU/512 MiB | 500 GiB ($6 plan: 1 TB), pooled per team | $0.01/GiB | Not listed |
| Oracle Cloud Always Free | A1 Flex up to 2 OCPU/12 GB, or E2.1.Micro (1/8 OCPU, 1 GB, **50 Mbps** internet) | 10 TB/month | not checked | Yes: São Paulo, Vinhedo, Santiago, Valparaíso, Bogotá |

Sources: [Hetzner regular-performance](https://www.hetzner.com/cloud/regular-performance/) (page notes products "currently unavailable" at check time), [Hetzner traffic](https://docs.hetzner.com/robot/general/traffic/), [Fly pricing](https://docs.fly.io/about/pricing), [Fly regions](https://docs.fly.io/reference/regions), [DO droplet pricing](https://www.digitalocean.com/pricing/droplets), [DO pricing details](https://docs.digitalocean.com/products/droplets/details/pricing/), [Oracle Always Free](https://docs.oracle.com/en-us/iaas/Content/FreeTier/freetier_topic-Always_Free_Resources.htm), [Oracle regions](https://docs.oracle.com/en-us/iaas/Content/General/Concepts/regions.htm).

Egress cost per TB over allowance (derived): Hetzner ~$1.20; DO ~$9.3 (1 TB = 931 GiB × $0.01); Fly $20 (NA/EU) / $40 (gru); n0 Pro/Dedicated $90.

- Oracle E2.1.Micro's 50 Mbps cap is below one Smooth-target Sharer to 7 relayed Viewers (56 Mbps). Oracle Always Free instances must be in the home region and idle ones can be reclaimed (P95 CPU, network, memory under 20% over 7 days).
- Vultr and AWS (sa-east-1) pricing were not retrievable (Vultr 403) / not checked.

### CPU and RAM

- **No published requirements.** The self-hosted guide and FAQ give no CPU/RAM/bandwidth figures, only a public IP and a DNS name, ports 80/443 (TCP) and 7842 (UDP, QAD) ([self-hosted](https://docs.iroh.computer/iroh-services/relays/self-hosted.md), [FAQ](https://docs.iroh.computer/about/faq)). No primary-source benchmark was found; third-party "benchmark" pages found in search cite no primary data and are not used.
- Relays are stateless (no database) ([FAQ](https://docs.iroh.computer/about/faq)). n0 says its relays hold "roughly 100k hole-punched connections, each pinging about every 5 seconds" ([blog](https://iroh.computer/blog/shared-relays)), without machine specs.
- n0 runs its own public relays on Hetzner Cloud (section 4), but instance types are not observable.
- Per-packet work is TLS decrypt + re-encrypt of WebSocket frames over TCP (relay transport in [p2p-transport.md](p2p-transport.md)); sizing for Rudá's rates would need a measurement (e.g. iroh's bench with a local relay plus the relay's metrics on port 9090).
- Access control: `access = "everyone"` or an allowlist of EndpointIds in the relay TOML ([main.rs](https://github.com/n0-computer/iroh/blob/v1.6.0/iroh-relay/src/main.rs)); FAQ also lists shared token or callback.

## Open / unverified

- Whether the ~1 Mbps ceiling was the public limiter (needs a rerun with `tracing` enabled or the `relay_conns_ratelimited` metric).
- Whether n0 "5 MB/s" means megabytes or megabits.
- Shared/Dedicated relay locations and whether a South American Dedicated region exists (dashboard/support only).
- iroh-relay CPU cost per relayed Mbps.
