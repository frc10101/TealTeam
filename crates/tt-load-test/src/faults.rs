//! The faults, done to a server this tool started itself.
//!
//! **The cable.** Every scout reaches the server through [`Cable`], a TCP
//! relay. Pulling it does what a pulled Ethernet cable does: nothing arrives
//! and nothing is refused. Bytes in flight wait, a connection opened now
//! hangs, and when the cable goes back in whatever waited is delivered late
//! -- including a save its scout already gave up on, which is the case the
//! record id exists for.
//!
//! **The power.** [`Server`] is the tt-web process. Killing it is SIGKILL, no
//! shutdown, while the cable is also pulled: a Pi with no power answers
//! nothing, rather than refusing. It comes back on the same database, and
//! the cable goes back in once it answers `/health`, as a Pi that has booted.
//! SIGKILL loses what the process held, not what the kernel had yet to write
//! to disk; a real power cut can also lose that. See docs/dev/LOAD_TEST.md.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::Context;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::watch;

/// A relay to `upstream` that can be unplugged.
pub struct Cable {
    plugged: watch::Sender<bool>,
    pub addr: std::net::SocketAddr,
}

impl Cable {
    pub async fn start(upstream: std::net::SocketAddr) -> anyhow::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (plugged, _) = watch::channel(true);
        let watch = plugged.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let plugged = watch.subscribe();
                tokio::spawn(relay(client, upstream, plugged));
            }
        });
        Ok(Self { plugged, addr })
    }

    pub fn set_plugged(&self, plugged: bool) {
        self.plugged.send_replace(plugged);
    }
}

async fn wait_plugged(plugged: &mut watch::Receiver<bool>) {
    // An error is the cable dropped, at the end of the run: nothing to wait for.
    let _ = plugged.wait_for(|in_| *in_).await;
}

async fn relay(
    client: TcpStream,
    upstream: std::net::SocketAddr,
    mut plugged: watch::Receiver<bool>,
) {
    // A SYN sent down a pulled cable is not answered.
    wait_plugged(&mut plugged).await;
    // A server that is off: the client finds out the way it would from a
    // rebooted Pi, by the connection closing.
    let Ok(server) = TcpStream::connect(upstream).await else {
        return;
    };
    let _ = client.set_nodelay(true);
    let _ = server.set_nodelay(true);
    let (client_read, client_write) = client.into_split();
    let (server_read, server_write) = server.into_split();
    let up = pump(client_read, server_write, plugged.clone());
    let down = pump(server_read, client_write, plugged);
    // Either side closing ends both, as a reset would.
    tokio::select! {
        _ = up => {}
        _ = down => {}
    }
}

/// Copy `from` to `to`, holding each chunk while the cable is out.
async fn pump(
    mut from: tokio::net::tcp::OwnedReadHalf,
    mut to: tokio::net::tcp::OwnedWriteHalf,
    mut plugged: watch::Receiver<bool>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        wait_plugged(&mut plugged).await;
        if to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
    let _ = to.shutdown().await;
}

/// What tt-web keeps from this tool's environment; everything else is
/// cleared, so no FIRST or TBA keys and no .env values from elsewhere reach
/// it. Windows cannot open a network socket without `SystemRoot` (os error
/// 10106), so there a few system variables go through. Linux gets none.
const PASSED_THROUGH: &[&str] = if cfg!(windows) {
    &["SystemRoot", "windir", "TEMP", "TMP"]
} else {
    &[]
};

/// The names in [`PASSED_THROUGH`] that `lookup` has a value for.
fn passed_through(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<(&'static str, OsString)> {
    PASSED_THROUGH
        .iter()
        .filter_map(|name| lookup(name).map(|value| (*name, value)))
        .collect()
}

/// A tt-web process on its own database, in `dir`.
pub struct Server {
    binary: PathBuf,
    dir: PathBuf,
    pub port: u16,
    child: Option<Child>,
}

impl Server {
    pub fn new(binary: &Path, dir: &Path) -> anyhow::Result<Self> {
        // A free port, found by asking for one and letting it go.
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        Ok(Self {
            binary: binary.to_path_buf(),
            dir: dir.to_path_buf(),
            port,
            child: None,
        })
    }

    pub fn database_url(dir: &Path) -> String {
        format!("sqlite://{}/load.db?mode=rwc", dir.display())
    }

    pub fn addr(&self) -> std::net::SocketAddr {
        ([127, 0, 0, 1], self.port).into()
    }

    /// Start it and wait until it answers.
    pub async fn start(&mut self) -> anyhow::Result<()> {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("server.log"))?;
        // Backups on, as on event day: their copy competes for the database.
        // The server never creates its backup folder, so it is made here.
        std::fs::create_dir_all(self.dir.join("backups"))?;
        // A clean environment (see PASSED_THROUGH): no FIRST or TBA keys, no .env from elsewhere.
        let spawned = Command::new(&self.binary)
            .current_dir(&self.dir)
            .env_clear()
            .envs(passed_through(|name| std::env::var_os(name)))
            .env("PORT", self.port.to_string())
            .env("DATABASE_URL", Self::database_url(&self.dir))
            .env("BACKUP_DIR", self.dir.join("backups"))
            .env("RUST_LOG", "warn")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting {}", self.binary.display()))?;
        self.child = Some(spawned);

        let health = format!("http://{}/health", self.addr());
        let log = self.dir.join("server.log");
        let child = self.child.as_mut().expect("just started");
        wait_for_health(child, &health, Duration::from_secs(30), &log).await
    }

    /// SIGKILL: no shutdown, nothing flushed by the process.
    pub async fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
        }
    }
}

/// Wait until `health` answers, for at most `within`. Gives up at once if
/// the process has already stopped, rather than waiting out the time.
async fn wait_for_health(
    child: &mut Child,
    health: &str,
    within: Duration,
    log: &Path,
) -> anyhow::Result<()> {
    // A connect to a closed port can take seconds to fail (about 2s on
    // Windows), so each try has its own limit and the whole wait a deadline.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!(
                "tt-web stopped before it was ready ({status}). Its messages are in {}",
                log.display()
            );
        }
        if let Ok(r) = client.get(health).send().await
            && r.status().is_success()
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "tt-web did not answer {health} within {}s. Its messages are in {}",
                within.as_secs(),
                log.display()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_variable_this_shell_does_not_have_is_not_passed_on() {
        assert!(passed_through(|_| None).is_empty());
    }

    #[test]
    #[cfg(not(windows))]
    fn on_linux_tt_web_gets_nothing_from_this_shell() {
        assert!(passed_through(|_| Some("x".into())).is_empty());
    }

    #[test]
    #[cfg(windows)]
    fn on_windows_tt_web_keeps_what_it_needs_to_open_a_socket() {
        let kept = passed_through(|_| Some("x".into()));
        assert!(kept.iter().any(|(name, _)| *name == "SystemRoot"));
        for (name, _) in &kept {
            assert!(["SystemRoot", "windir", "TEMP", "TMP"].contains(name));
        }
    }

    #[tokio::test]
    async fn the_health_wait_gives_up_at_once_when_the_server_has_stopped() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let health = format!("http://127.0.0.1:{port}/health");
        let waited = tokio::time::timeout(
            Duration::from_secs(20),
            wait_for_health(
                &mut child,
                &health,
                Duration::from_secs(120),
                Path::new("server.log"),
            ),
        )
        .await;
        let result = waited.expect("the wait should give up long before 120s");
        let e = result.expect_err("a stopped server is an error");
        assert!(format!("{e:#}").contains("stopped"), "{e:#}");
    }

    async fn echo_server() -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 64];
                    while let Ok(n) = s.read(&mut buf).await {
                        if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        addr
    }

    #[tokio::test]
    async fn a_pulled_cable_holds_bytes_and_delivers_them_when_plugged_back() {
        let cable = Cable::start(echo_server().await).await.unwrap();
        let mut s = TcpStream::connect(cable.addr).await.unwrap();
        let mut buf = [0u8; 5];

        s.write_all(b"hello").await.unwrap();
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");

        cable.set_plugged(false);
        s.write_all(b"again").await.unwrap();
        let waited = tokio::time::timeout(Duration::from_millis(300), s.read_exact(&mut buf)).await;
        assert!(waited.is_err(), "nothing comes back down a pulled cable");

        cable.set_plugged(true);
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"again", "and it arrives once plugged back in");
    }

    #[tokio::test]
    async fn a_connection_opened_while_unplugged_hangs_rather_than_failing() {
        let cable = Cable::start(echo_server().await).await.unwrap();
        cable.set_plugged(false);
        let mut s = TcpStream::connect(cable.addr).await.unwrap();
        s.write_all(b"x").await.unwrap();
        let mut buf = [0u8; 1];
        let waited = tokio::time::timeout(Duration::from_millis(300), s.read_exact(&mut buf)).await;
        assert!(waited.is_err());
        cable.set_plugged(true);
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"x");
    }
}
