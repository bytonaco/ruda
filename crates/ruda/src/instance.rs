//! One Rudá per device. The first launch holds a lock file in the app data
//! dir and listens on loopback; a later launch (a `ruda://` link clicked
//! while Rudá runs, on Windows, or the binary started twice) hands its link
//! to the first and exits. Two processes would share one Device Identity
//! and could each be in a Room.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LOCK: &str = "instance.lock";
const ADDR: &str = "instance.addr";
/// How long a later launch waits for the first to publish its address.
const FIND_FIRST: Duration = Duration::from_secs(3);
/// A hand-over is one short line; anything longer is not one of ours.
const MAX_LINE: u64 = 4096;

pub enum Claim {
    /// No other Rudá runs: this one is it.
    First(First),
    /// Another Rudá runs: hand it the link and exit.
    Running(Running),
}

pub struct First {
    lock: File,
    listener: TcpListener,
    token: String,
}

pub struct Running {
    dir: PathBuf,
}

/// Claims the device for this process, using `dir` for the lock.
pub fn claim(dir: &Path) -> io::Result<Claim> {
    std::fs::create_dir_all(dir)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Ok(Claim::Running(Running {
                dir: dir.to_path_buf(),
            }));
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    // The token keeps other local programs from posing as a later launch.
    std::fs::write(
        dir.join(ADDR),
        format!("{} {token}", listener.local_addr()?.port()),
    )?;
    Ok(Claim::First(First {
        lock,
        listener,
        token,
    }))
}

impl First {
    /// Calls `on_launch` on a background thread for every later launch,
    /// with its `ruda://` link if it had one. Holds the claim until exit.
    pub fn listen(self, on_launch: impl Fn(Option<String>) + Send + 'static) {
        let First {
            lock,
            listener,
            token,
        } = self;
        std::thread::Builder::new()
            .name("ruda-instance".into())
            .spawn(move || {
                let _lock = lock;
                for stream in listener.incoming().flatten() {
                    if let Some(link) = read_hand_over(stream, &token) {
                        on_launch(link);
                    }
                }
            })
            .ok();
    }
}

/// The link a later launch sent, `Some(None)` for none, or `None` if the
/// caller did not know the token.
fn read_hand_over(stream: TcpStream, token: &str) -> Option<Option<String>> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut lines = BufReader::new(stream.take(MAX_LINE)).lines();
    if lines.next()?.ok()? != token {
        return None;
    }
    let link = lines.next().and_then(Result::ok).unwrap_or_default();
    Some(crate::link::invite_from_args([link]))
}

impl Running {
    /// Sends `link` (or nothing, to bring the window forward) to the
    /// running Rudá.
    pub fn hand_over(&self, link: Option<&str>) -> io::Result<()> {
        let start = Instant::now();
        loop {
            match self.try_hand_over(link) {
                Ok(()) => return Ok(()),
                // The first launch may not have written its address yet.
                Err(_) if start.elapsed() < FIND_FIRST => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn try_hand_over(&self, link: Option<&str>) -> io::Result<()> {
        let text = std::fs::read_to_string(self.dir.join(ADDR))?;
        let (port, token) = text
            .split_once(' ')
            .ok_or_else(|| io::Error::other("no instance address"))?;
        let port: u16 = port.parse().map_err(io::Error::other)?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
        writeln!(stream, "{token}")?;
        writeln!(stream, "{}", link.unwrap_or_default())?;
        stream.flush()
    }
}
