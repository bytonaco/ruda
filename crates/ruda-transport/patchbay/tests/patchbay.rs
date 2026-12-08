//! Real iroh, through `ruda-transport`, on patchbay's virtual networks:
//! NAT traversal and link conditions. Linux only (user and network
//! namespaces); see docs/testing.md for how to run it, including the manual
//! Linux-VM route for hosts without user namespaces.
//!
//! Adapted from iroh's own `tests/patchbay` suite.
#![cfg(target_os = "linux")]

use anyhow::{Context, Result, bail};
use iroh::endpoint::presets;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayMap, RelayMode};
use iroh_base::RelayUrl;
use iroh_relay::{
    RelayConfig, RelayQuicConfig,
    server::{
        AllowAll, CertConfig, QuicConfig, RelayConfig as RelayServerConfig, Server, ServerConfig,
        TlsConfig, testing::self_signed_tls_certs_and_config,
    },
};
use patchbay::{Device, IfaceConfig, IpSupport, Lab, LinkCondition, LinkDirection, Nat, TestGuard};
use ruda_transport::iroh::{IrohConnection, IrohTransport, quic_config};
use ruda_transport::{Connection, Path, Transport};
use std::future::Future;
use std::net::{IpAddr, Ipv6Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use testdir::testdir;
use tokio::sync::oneshot;

/// Init the user namespace before any thread starts.
#[ctor::ctor(unsafe)]
fn userns() {
    patchbay::init_userns().expect("failed to init userns");
}

// ---- lab -------------------------------------------------------------

async fn run_relay_server() -> Result<(RelayMap, Server)> {
    let bind_ip: IpAddr = Ipv6Addr::UNSPECIFIED.into();
    let (_certs, server_config) = self_signed_tls_certs_and_config();
    let mut relay = RelayServerConfig::new((bind_ip, 80));
    relay.tls = Some(TlsConfig::new(
        (bind_ip, 443),
        CertConfig::Manual { server_config },
    ));
    relay.key_cache_capacity = Some(1024);
    relay.access = Arc::new(AllowAll);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new((bind_ip, 7842)));
    let server = Server::spawn(config).await?;
    let url: RelayUrl = "https://relay.test".parse()?;
    let quic = server
        .quic_addr()
        .map(|addr| RelayQuicConfig::new(addr.port()));
    Ok((RelayConfig::new(url, quic).into(), server))
}

/// A lab with a relay on `https://relay.test`.
async fn lab_with_relay() -> Result<(Lab, RelayMap, tokio::task::JoinHandle<()>, TestGuard)> {
    let (lab, guard) = Lab::for_test(testdir!()).await?;
    let dc = lab
        .add_router("dc")
        .ip_support(IpSupport::DualStack)
        .build()
        .await?;
    let dev = lab.add_device("relay").uplink(dc.id()).build().await?;
    let dns = lab.dns_server()?;
    dns.set_host("relay.test", dev.ip().context("relay IPv4")?.into())?;
    dns.set_host("relay.test", dev.ip6().context("relay IPv6")?.into())?;
    let (tx, rx) = oneshot::channel();
    let task = dev.spawn(async move |_| {
        let (map, _server) = run_relay_server().await.unwrap();
        tx.send(map).unwrap();
        std::future::pending::<()>().await;
    })?;
    Ok((lab, rx.await?, task, guard))
}

fn builder(relays: RelayMap) -> iroh::endpoint::Builder {
    Endpoint::builder(presets::Minimal)
        .relay_mode(RelayMode::Custom(relays))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .transport_config(quic_config())
}

async fn transport(relays: RelayMap) -> Result<IrohTransport> {
    let ep = builder(relays).bind().await?;
    ep.online().await;
    Ok(IrohTransport::from_endpoint(ep))
}

async fn wait<T>(what: &str, limit: Duration, mut f: impl FnMut() -> Option<T>) -> Result<T> {
    let start = Instant::now();
    loop {
        if let Some(v) = f() {
            return Ok(v);
        }
        if start.elapsed() > limit {
            bail!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What the dialer runs once connected; the acceptor just echoes control.
type Run = Box<
    dyn FnOnce(Device, IrohConnection) -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send,
>;

fn run<F, Fut>(f: F) -> Run
where
    F: FnOnce(Device, IrohConnection) -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    Box::new(move |d, c| Box::pin(f(d, c)))
}

/// Connects `dialer` to `acceptor` through the relay and runs `body` on the
/// dialer's side, with the acceptor echoing control bytes until `body` ends.
async fn pair(relays: RelayMap, acceptor: Device, dialer: Device, body: Run) -> Result<()> {
    let (addr_tx, addr_rx) = oneshot::channel::<(ruda_transport::PeerId, String)>();
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let relays2 = relays.clone();
    let server = acceptor.spawn(async move |_| -> Result<()> {
        let mut t = transport(relays2).await?;
        addr_tx
            .send((t.local_id(), t.relay_url()))
            .map_err(|_| anyhow::anyhow!("dialer gone"))?;
        let mut conn = wait("accept", Duration::from_secs(30), || t.accept()).await?;
        let mut done = done_rx;
        loop {
            while let Some(b) = conn.recv_control() {
                conn.send_control(&b)?;
            }
            if done.try_recv().is_ok() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })?;
    let client = dialer.spawn(async move |dev| -> Result<()> {
        let mut t = transport(relays).await?;
        let (id, relay_url) = addr_rx.await?;
        let conn = t.connect(id, &relay_url)?;
        let res = body(dev, conn).await;
        let _ = done_tx.send(());
        res
    })?;
    let (s, c) = tokio::join!(server, client);
    s??;
    c??;
    Ok(())
}

/// Waits for the control channel to carry bytes both ways.
async fn echo(conn: &mut IrohConnection, limit: Duration) -> Result<()> {
    conn.send_control(b"ping")?;
    let got = wait("echo", limit, || conn.recv_control()).await?;
    anyhow::ensure!(got == b"ping", "echo differs");
    Ok(())
}

async fn wait_path(conn: &IrohConnection, want: Path, limit: Duration) -> Result<()> {
    wait(&format!("{want:?} path"), limit, || {
        (conn.stats().path == want).then_some(())
    })
    .await
}

// ---- NAT -------------------------------------------------------------

/// Easy (home router) NATs on both sides: the connection starts on the relay
/// and becomes direct.
#[tokio::test]
async fn easy_nat_gets_a_direct_path() -> Result<()> {
    let (lab, relays, _relay, guard) = lab_with_relay().await?;
    let nat1 = lab.add_router("nat1").nat(Nat::Moderate).build().await?;
    let nat2 = lab.add_router("nat2").nat(Nat::Moderate).build().await?;
    let a = lab.add_device("acceptor").uplink(nat1.id()).build().await?;
    let d = lab.add_device("dialer").uplink(nat2.id()).build().await?;
    pair(
        relays.clone(),
        a,
        d,
        run(async |_, mut conn| {
            echo(&mut conn, Duration::from_secs(20)).await?;
            wait_path(&conn, Path::Direct, Duration::from_secs(30)).await?;
            echo(&mut conn, Duration::from_secs(10)).await
        }),
    )
    .await?;
    guard.ok();
    Ok(())
}

/// Symmetric NATs on both sides: traffic flows but stays relayed. Then the
/// acceptor's second uplink, behind an open NAT, comes up and the path
/// upgrades to direct.
#[tokio::test]
async fn symmetric_nat_stays_relayed_then_upgrades() -> Result<()> {
    let (lab, relays, _relay, guard) = lab_with_relay().await?;
    let strict_a = lab.add_router("strict_a").nat(Nat::Strict).build().await?;
    let strict_b = lab.add_router("strict_b").nat(Nat::Strict).build().await?;
    let open = lab.add_router("open").nat(Nat::Open).build().await?;
    let a = lab
        .add_device("acceptor")
        .iface("eth0", IfaceConfig::routed(strict_a.id()))
        .iface("eth1", IfaceConfig::routed(open.id()).down())
        .build()
        .await?;
    let d = lab
        .add_device("dialer")
        .uplink(strict_b.id())
        .build()
        .await?;
    let acceptor = a.clone();
    pair(
        relays.clone(),
        a,
        d,
        run(async move |_, mut conn| {
            echo(&mut conn, Duration::from_secs(20)).await?;
            // Hole punching between two symmetric NATs cannot work.
            tokio::time::sleep(Duration::from_secs(15)).await;
            anyhow::ensure!(
                conn.stats().path == Path::Relayed,
                "symmetric NATs reached a direct path"
            );
            echo(&mut conn, Duration::from_secs(10)).await?;
            acceptor.iface("eth1").context("eth1")?.link_up().await?;
            wait_path(&conn, Path::Direct, Duration::from_secs(40)).await?;
            echo(&mut conn, Duration::from_secs(10)).await
        }),
    )
    .await?;
    guard.ok();
    Ok(())
}

// ---- link conditions ------------------------------------------------

/// Worsening links, from good wifi to the edge of coverage: the connection
/// keeps carrying control traffic, the measured RTT follows the link up, and
/// the path does not flap. The Share-side policy (floor, base layer, pause,
/// no IDR on a path change) is driven by the same `Stats` in the `ruda-sim`
/// scenarios.
#[tokio::test]
async fn link_conditions_degrade_rtt_without_dropping_the_connection() -> Result<()> {
    let (lab, relays, _relay, guard) = lab_with_relay().await?;
    let nat1 = lab.add_router("nat1").nat(Nat::Moderate).build().await?;
    let nat2 = lab.add_router("nat2").nat(Nat::Moderate).build().await?;
    let a = lab.add_device("acceptor").uplink(nat1.id()).build().await?;
    let d = lab.add_device("dialer").uplink(nat2.id()).build().await?;
    let ladder = [
        LinkCondition::new()
            .rate_mbit(25)
            .rtt_ms(40)
            .jitter_ms(12)
            .loss_pct(1.0),
        LinkCondition::new()
            .rate_mbit(8)
            .rtt_ms(90)
            .jitter_ms(15)
            .loss_pct(2.0),
        LinkCondition::new()
            .rate_kbit(800)
            .rtt_ms(450)
            .jitter_ms(60)
            .loss_pct(8.0),
    ];
    let dialer = d.clone();
    pair(
        relays.clone(),
        a,
        d,
        run(async move |_, mut conn| {
            echo(&mut conn, Duration::from_secs(20)).await?;
            wait_path(&conn, Path::Direct, Duration::from_secs(30)).await?;
            let mut last_rtt = Duration::ZERO;
            for (step, cond) in ladder.into_iter().enumerate() {
                dialer
                    .iface("eth0")
                    .context("eth0")?
                    .set_condition(cond, LinkDirection::Both)
                    .await?;
                tokio::time::sleep(Duration::from_secs(8)).await;
                echo(&mut conn, Duration::from_secs(30)).await?;
                let rtt = conn.stats().rtt;
                anyhow::ensure!(
                    conn.stats().path == Path::Direct,
                    "path flapped at step {step}"
                );
                anyhow::ensure!(rtt >= last_rtt / 2, "rtt fell sharply at step {step}");
                last_rtt = rtt;
            }
            anyhow::ensure!(
                last_rtt >= Duration::from_millis(300),
                "rtt {last_rtt:?} does not show the 450 ms link"
            );
            Ok(())
        }),
    )
    .await?;
    guard.ok();
    Ok(())
}
