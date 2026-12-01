//! The protocol's own `ErrorClass` against the error classes that the
//! generated types of qrab-qapi know from the pinned QEMU releases.

use qapi_protocol::{ErrorClass, RemoteError};

#[test]
fn every_error_class_of_the_pinned_releases_is_known() {
    let classes = qapi::metadata::ENUMS
        .get("QapiErrorClass")
        .expect("the generated error classes");
    assert!(!classes.variants().is_empty());
    for variant in classes.variants() {
        let wire = variant.wire_name();
        let class = RemoteError::new(wire, "").known_class();
        assert_eq!(class.map(ErrorClass::as_str), Some(wire), "{wire}");
    }
}

#[test]
fn an_unknown_class_stays_a_string() {
    let error = RemoteError::new("FutureClass", "from a newer QEMU");
    assert_eq!(error.known_class(), None);
    assert_eq!(error.class, "FutureClass");
}

#[test]
fn a_peer_s_error_text_is_shown_escaped_and_bounded() {
    // A guest agent chooses its error text: a log line of it can hold no
    // newline, terminal escape or reordering mark, nor megabytes of it.
    let error = RemoteError::new("Generic\nError", "a\nb\u{1b}[31m\u{202e}c");
    let shown = error.to_string();
    assert!(!shown.contains(['\n', '\u{1b}', '\u{202e}']), "{shown}");
    assert_eq!(shown, r"Generic\u{a}Error: a\u{a}b\u{1b}[31m\u{202e}c");
    assert_eq!(
        error.desc, "a\nb\u{1b}[31m\u{202e}c",
        "the field stays verbatim"
    );
    let long = RemoteError::new("GenericError", "x".repeat(8 << 20));
    assert!(long.to_string().len() < 1024);
    assert!(long.to_string().ends_with("more bytes)"));
}
