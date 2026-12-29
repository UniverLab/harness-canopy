//! The daemon port the TUI falls back to when the database holds none.
//!
//! Outside tests [`fallback_port`] returns the released default it is given,
//! so the shipped binary is unchanged. In a test build it returns the port
//! the test set with [`set_test_port`], or port 1 when the test set none, so
//! a request that is not meant for a fake listener is refused at once and
//! never reaches the developer's live daemon.

use std::cell::Cell;

thread_local! {
    static TEST_PORT: Cell<Option<u16>> = const { Cell::new(None) };
}

/// Point this thread's daemon fallback at `port` (a test's own listener).
#[cfg(test)]
pub(crate) fn set_test_port(port: u16) {
    TEST_PORT.with(|cell| cell.set(Some(port)));
}

/// The daemon port to use when the database holds none: `released` in the
/// shipped binary, the test port (or port 1) in a test build.
pub(crate) fn fallback_port(released: u16) -> u16 {
    if cfg!(test) {
        return TEST_PORT.with(|cell| cell.get()).unwrap_or(1);
    }
    released
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_test_port_falls_back_to_port_one_not_the_daemon() {
        std::thread::spawn(|| {
            assert_eq!(fallback_port(7755), 1);
        })
        .join()
        .expect("thread");
    }

    #[test]
    fn set_test_port_is_what_the_fallback_returns() {
        std::thread::spawn(|| {
            set_test_port(40123);
            assert_eq!(fallback_port(7755), 40123);
            assert_eq!(fallback_port(crate::resolve_port(None)), 40123);
        })
        .join()
        .expect("thread");
    }

    #[test]
    fn a_refused_fallback_port_refuses_the_connection_at_once() {
        std::thread::spawn(|| {
            let port = fallback_port(7755);
            assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
        })
        .join()
        .expect("thread");
    }
}
