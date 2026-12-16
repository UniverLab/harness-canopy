//! Tests for the injectable clipboard core: stub writers stand in for
//! `arboard` and `powershell.exe`, so no test touches the real clipboard or
//! starts a process.

use super::*;
use std::cell::{Cell, RefCell};

struct Calls<'a> {
    label: &'static str,
    order: Option<&'a RefCell<Vec<&'static str>>>,
    count: Cell<usize>,
    seen: RefCell<Vec<String>>,
    result: bool,
}

impl<'a> Calls<'a> {
    fn new(result: bool) -> Self {
        Self {
            label: "",
            order: None,
            count: Cell::new(0),
            seen: RefCell::new(Vec::new()),
            result,
        }
    }

    fn named(label: &'static str, order: &'a RefCell<Vec<&'static str>>, result: bool) -> Self {
        Self {
            label,
            order: Some(order),
            count: Cell::new(0),
            seen: RefCell::new(Vec::new()),
            result,
        }
    }

    fn writer(&self) -> impl Fn(&str) -> bool + '_ {
        |text: &str| {
            if let Some(order) = self.order {
                order.borrow_mut().push(self.label);
            }
            self.count.set(self.count.get() + 1);
            self.seen.borrow_mut().push(text.to_owned());
            self.result
        }
    }
}

#[test]
fn wsl_runs_both_writers_and_powershell_alone_succeeds() {
    let order = RefCell::new(Vec::new());
    let arboard = Calls::named("arboard", &order, false);
    let powershell = Calls::named("powershell", &order, true);

    assert!(set_text_with(
        "hello",
        true,
        &arboard.writer(),
        &powershell.writer()
    ));
    assert_eq!(arboard.count.get(), 1);
    assert_eq!(powershell.count.get(), 1);
    assert_eq!(*order.borrow(), vec!["powershell", "arboard"]);
}

#[test]
fn wsl_arboard_alone_succeeds() {
    let arboard = Calls::new(true);
    let powershell = Calls::new(false);

    assert!(set_text_with(
        "hello",
        true,
        &arboard.writer(),
        &powershell.writer()
    ));
    assert_eq!(arboard.count.get(), 1);
    assert_eq!(powershell.count.get(), 1);
}

#[test]
fn non_wsl_never_calls_powershell() {
    let arboard = Calls::new(true);
    let powershell = Calls::new(true);

    assert!(set_text_with(
        "hello",
        false,
        &arboard.writer(),
        &powershell.writer()
    ));
    assert_eq!(arboard.count.get(), 1);
    assert_eq!(powershell.count.get(), 0);
}

#[test]
fn all_writers_failing_returns_false() {
    let arboard = Calls::new(false);
    let powershell = Calls::new(false);

    assert!(!set_text_with(
        "hello",
        true,
        &arboard.writer(),
        &powershell.writer()
    ));
    assert!(!set_text_with(
        "hello",
        false,
        &arboard.writer(),
        &powershell.writer()
    ));
}

#[test]
fn stubs_receive_byte_identical_text() {
    let text = "héllo\n世界\n🎉\nlast line";
    let arboard = Calls::new(true);
    let powershell = Calls::new(true);

    assert!(set_text_with(
        text,
        true,
        &arboard.writer(),
        &powershell.writer()
    ));
    for seen in arboard
        .seen
        .borrow()
        .iter()
        .chain(powershell.seen.borrow().iter())
    {
        assert_eq!(seen.as_bytes(), text.as_bytes());
        assert_eq!(seen, text);
    }
    assert_eq!(arboard.seen.borrow().len(), 1);
    assert_eq!(powershell.seen.borrow().len(), 1);
}

#[test]
fn failing_writers_log_message_built_by_no_writer_message() {
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    struct WarnCapture(Arc<Mutex<Vec<(tracing::Level, String)>>>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for WarnCapture {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _ctx: tracing_subscriber::layer::Context<'_, S>,
        ) {
            struct MsgVisitor(String);
            impl tracing::field::Visit for MsgVisitor {
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    if field.name() == "message" {
                        self.0 = value.to_owned();
                    }
                }

                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut visitor = MsgVisitor(String::new());
            event.record(&mut visitor);
            self.0
                .lock()
                .expect("capture lock")
                .push((*event.metadata().level(), visitor.0));
        }
    }

    let text = "secret-to-copy";
    let arboard = Calls::new(false);
    let powershell = Calls::new(false);
    let captured = Arc::new(Mutex::new(Vec::new()));
    let subscriber = tracing_subscriber::registry().with(WarnCapture(Arc::clone(&captured)));

    tracing::subscriber::with_default(subscriber, || {
        assert!(!set_text_with(
            text,
            true,
            &arboard.writer(),
            &powershell.writer()
        ));
        let ok = Calls::new(true);
        assert!(set_text_with(
            text,
            true,
            &ok.writer(),
            &powershell.writer()
        ));
    });

    let logs = captured.lock().expect("capture lock");
    let expected = no_writer_message(text.len(), true);
    assert_eq!(logs.as_slice(), &[(tracing::Level::WARN, expected.clone())]);
    assert_eq!(
        expected,
        format!(
            "clipboard: no writer accepted {} bytes (wsl=true)",
            text.len()
        )
    );
    assert!(!expected.contains(text));
}

#[test]
fn no_writer_message_format() {
    assert_eq!(
        no_writer_message(12, true),
        "clipboard: no writer accepted 12 bytes (wsl=true)"
    );
    assert_eq!(
        no_writer_message(12, false),
        "clipboard: no writer accepted 12 bytes (wsl=false)"
    );
    assert!(!no_writer_message(9, true).contains("copied-text"));
}
