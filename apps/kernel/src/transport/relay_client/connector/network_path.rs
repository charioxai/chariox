//! Row 1086: the relay connection follows the machine's active network. A phone moves between
//! Wi-Fi networks and mobile data; the connector learns of it here instead of from a read timeout
//! (45 s) or the next renewal backoff step (up to a minute).
//!
//! The path is the local address the operating system would use to reach the internet, per address
//! family: a UDP socket "connected" to a documentation address sends no packet, but the kernel
//! picks the route and source address it would use for any internet host. No new dependency and no
//! platform API: the same probe works wherever std's UDP sockets do.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::sleep;
use tokio_tungstenite::MaybeTlsStream;

/// How often the path is looked at.
pub(crate) const NETWORK_PATH_PROBE_INTERVAL: Duration = Duration::from_secs(2);
/// How long a new path must hold before it counts, so a network that is still settling does not
/// make the connection flap.
pub(crate) const NETWORK_PATH_DEBOUNCE: Duration = Duration::from_secs(1);

// RFC 5737 / RFC 3849 documentation addresses: never reached, only routed.
const PROBE_V4: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1)), 9);
const PROBE_V6: SocketAddr = SocketAddr::new(
    IpAddr::V6(Ipv6Addr::new(0x2001, 0x0db8, 0, 0, 0, 0, 0, 1)),
    9,
);

/// The local addresses the machine would use to reach the internet now; `None` where a family has
/// no route.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct NetworkPath {
    pub(crate) v4: Option<IpAddr>,
    pub(crate) v6: Option<IpAddr>,
}

impl NetworkPath {
    pub(crate) fn probe() -> Self {
        Self {
            v4: source_for(PROBE_V4),
            v6: source_for(PROBE_V6),
        }
    }

    /// Whether a socket bound to `local` no longer sits on this path: its family now leaves from
    /// another address, or has no route while the other family has one. Without any route there is
    /// nowhere better to go, so the socket is left alone.
    pub(crate) fn moved_away_from(&self, local: IpAddr) -> bool {
        let (same, other) = if local.is_ipv4() {
            (self.v4, self.v6)
        } else {
            (self.v6, self.v4)
        };
        match same {
            Some(now) => now != local,
            None => other.is_some(),
        }
    }
}

fn source_for(target: SocketAddr) -> Option<IpAddr> {
    let any: SocketAddr = if target.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let socket = UdpSocket::bind(any).ok()?;
    socket.connect(target).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// The local address of the relay socket, to compare with the path.
pub(crate) fn socket_local_ip(socket: &crate::outbound_dial::WebSocket) -> Option<IpAddr> {
    let local = match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => stream.local_addr(),
        MaybeTlsStream::Rustls(stream) => stream.get_ref().0.local_addr(),
        _ => return None,
    };
    local.ok().map(|local| local.ip())
}

/// A probe task publishing each settled path change. Dropping it stops the task.
pub(crate) struct NetworkPathWatch {
    receiver: watch::Receiver<NetworkPath>,
    task: Option<JoinHandle<()>>,
}

impl NetworkPathWatch {
    pub(crate) fn spawn() -> Self {
        Self::spawn_with(
            NetworkPath::probe,
            NETWORK_PATH_PROBE_INTERVAL,
            NETWORK_PATH_DEBOUNCE,
        )
    }

    pub(crate) fn spawn_with<P>(mut probe: P, interval: Duration, debounce: Duration) -> Self
    where
        P: FnMut() -> NetworkPath + Send + 'static,
    {
        let initial = probe();
        let (sender, receiver) = watch::channel(initial);
        let task = tokio::spawn(async move {
            let mut settled = initial;
            loop {
                sleep(interval).await;
                let seen = probe();
                if seen == settled {
                    continue;
                }
                sleep(debounce).await;
                // Still moving: the next round looks again.
                if probe() != seen {
                    continue;
                }
                settled = seen;
                if sender.send(seen).is_err() {
                    break;
                }
            }
        });
        Self {
            receiver,
            task: Some(task),
        }
    }

    /// A path fed by the caller (tests drive the connector's real entry points with it).
    #[cfg(test)]
    pub(crate) fn from_receiver(receiver: watch::Receiver<NetworkPath>) -> Self {
        Self {
            receiver,
            task: None,
        }
    }
}

impl Drop for NetworkPathWatch {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

/// The connector's view of the path: waits that end early on a real change, and the change itself
/// for the backoff reset.
pub(crate) struct PathFollower {
    watch: NetworkPathWatch,
    last: NetworkPath,
    alive: bool,
    changed: bool,
}

impl PathFollower {
    pub(crate) fn new(watch: NetworkPathWatch) -> Self {
        let last = *watch.receiver.borrow();
        Self {
            watch,
            last,
            alive: true,
            changed: false,
        }
    }

    pub(crate) fn alive(&self) -> bool {
        self.alive
    }

    pub(crate) fn current(&self) -> NetworkPath {
        self.last
    }

    /// The next real change of the path; false when the published value is the one already seen,
    /// or when the watch ended (then this follower stops asking).
    pub(crate) async fn next_change(&mut self) -> bool {
        match self.watch.receiver.changed().await {
            Err(_) => {
                self.alive = false;
                false
            }
            Ok(()) => {
                let now = *self.watch.receiver.borrow_and_update();
                if now == self.last {
                    return false;
                }
                self.last = now;
                true
            }
        }
    }

    /// Waits `delay`. True when shutdown was asked; a path change ends the wait early and is kept
    /// for [`PathFollower::take_change`].
    pub(crate) async fn wait(
        &mut self,
        shutdown: &mut watch::Receiver<bool>,
        delay: Duration,
    ) -> bool {
        let wait = sleep(delay);
        tokio::pin!(wait);
        loop {
            let alive = self.alive;
            tokio::select! {
                changed = shutdown.changed() => return changed.is_ok() && *shutdown.borrow(),
                _ = &mut wait => return false,
                moved = self.next_change(), if alive => {
                    if moved {
                        self.changed = true;
                        return false;
                    }
                }
            }
        }
    }

    /// Whether a wait ended on a path change since the last call.
    pub(crate) fn take_change(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn path(v4: &str) -> NetworkPath {
        NetworkPath {
            v4: Some(v4.parse().unwrap()),
            v6: None,
        }
    }

    #[test]
    fn a_socket_moved_away_when_its_family_leaves_from_another_address_or_only_the_other_family_routes(
    ) {
        let local: IpAddr = "192.168.1.20".parse().unwrap();
        assert!(!path("192.168.1.20").moved_away_from(local));
        assert!(path("10.64.0.7").moved_away_from(local));
        let v6_only = NetworkPath {
            v4: None,
            v6: Some("2a02::5".parse().unwrap()),
        };
        assert!(v6_only.moved_away_from(local));
        assert!(
            !NetworkPath::default().moved_away_from(local),
            "without any route there is nowhere to move"
        );
    }

    #[test]
    fn the_probe_names_a_real_local_address_or_none() {
        let probed = NetworkPath::probe();
        for ip in [probed.v4, probed.v6].into_iter().flatten() {
            assert!(!ip.is_unspecified());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_settled_change_is_published_once_and_a_blip_or_a_stable_path_never() {
        let current = Arc::new(Mutex::new(path("192.168.1.20")));
        let probe = {
            let current = Arc::clone(&current);
            move || *current.lock().unwrap()
        };
        let watch =
            NetworkPathWatch::spawn_with(probe, NETWORK_PATH_PROBE_INTERVAL, NETWORK_PATH_DEBOUNCE);
        let mut receiver = watch.receiver.clone();
        // Stable for a minute: nothing published. (Changes fall between probe ticks, which come every 2 s.)
        sleep(Duration::from_millis(60_500)).await;
        assert!(
            !receiver.has_changed().unwrap(),
            "a stable path is never published"
        );
        // A blip seen by one probe but gone before the debounce looks again: not published.
        *current.lock().unwrap() = path("10.64.0.7");
        sleep(NETWORK_PATH_PROBE_INTERVAL).await;
        *current.lock().unwrap() = path("192.168.1.20");
        sleep(Duration::from_secs(10)).await;
        assert!(!receiver.has_changed().unwrap(), "a blip is not a change");
        // A real move: published within the probe interval plus the debounce, and once.
        *current.lock().unwrap() = path("10.64.0.7");
        sleep(NETWORK_PATH_PROBE_INTERVAL + NETWORK_PATH_DEBOUNCE + Duration::from_millis(100))
            .await;
        assert!(receiver.has_changed().unwrap());
        assert_eq!(*receiver.borrow_and_update(), path("10.64.0.7"));
        sleep(Duration::from_secs(30)).await;
        assert!(
            !receiver.has_changed().unwrap(),
            "one change, one publication"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_wait_ends_early_on_a_change_and_not_on_a_republished_same_path() {
        let (sender, receiver) = watch::channel(path("192.168.1.20"));
        let mut follower = PathFollower::new(NetworkPathWatch::from_receiver(receiver));
        let (_stop_tx, mut stop) = watch::channel(false);
        let republish = tokio::spawn({
            let sender = sender.clone();
            async move {
                sleep(Duration::from_secs(1)).await;
                sender.send(path("192.168.1.20")).unwrap();
            }
        });
        let started = tokio::time::Instant::now();
        assert!(!follower.wait(&mut stop, Duration::from_secs(5)).await);
        assert!(
            started.elapsed() >= Duration::from_secs(5),
            "the same path does not end a wait"
        );
        assert!(!follower.take_change());
        republish.await.unwrap();
        tokio::spawn(async move {
            sleep(Duration::from_secs(1)).await;
            sender.send(path("10.64.0.7")).unwrap();
            std::future::pending::<()>().await;
        });
        let started = tokio::time::Instant::now();
        assert!(!follower.wait(&mut stop, Duration::from_secs(60)).await);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "a change ends the wait at once"
        );
        assert!(follower.take_change());
        assert!(!follower.take_change(), "a change is taken once");
        assert_eq!(follower.current(), path("10.64.0.7"));
    }
}
