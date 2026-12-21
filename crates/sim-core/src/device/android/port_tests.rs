use super::*;

// Share this lock with the SDK teardown fixture. Simulated sockets make
// selection independent of any emulators already running on the host.
pub(super) static PORT_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn overlapping_boots_with_the_same_adb_list_get_distinct_ports() {
    let _lock = PORT_TESTS.blocking_lock();
    let first = reserve_port(&[], |_| true).unwrap();
    let second = reserve_port(&[], |_| true).unwrap();
    assert_eq!((first.0, second.0), (5554, 5556));
    drop(first);
    let replacement = reserve_port(&[], |_| true).unwrap();
    assert_eq!(replacement.0, 5554);
    assert_eq!(reserve_port(&[], |_| true).unwrap().0, 5558);
}

#[test]
fn rejects_adb_serial_and_either_busy_socket() {
    let _lock = PORT_TESTS.blocking_lock();
    let port = reserve_port(&["emulator-5554".into()], |p| p != 5556 && p != 5559).unwrap();
    assert_eq!(port.0, 5560);
}

#[test]
fn exhaustion_never_probes_reserved_ports() {
    let _lock = PORT_TESTS.blocking_lock();
    let ports: Vec<_> = (0..32)
        .map(|_| reserve_port(&[], |_| true).unwrap())
        .collect();
    assert_eq!(ports.last().unwrap().0, 5616);
    assert!(matches!(
        reserve_port(&[], |_| panic!("probed a reserved port")),
        Err(Error::NoPort)
    ));
}

#[test]
fn sdk_never_reserves_a_port_above_5616() {
    let _lock = PORT_TESTS.blocking_lock();
    assert!(matches!(
        reserve_port(&[], |p| p > 5616),
        Err(Error::NoPort)
    ));
}

#[test]
fn quarantine_blocks_reuse_even_when_adb_and_sockets_look_free() {
    let _lock = PORT_TESTS.blocking_lock();
    let port = reserve_port(&[], |_| true).unwrap();
    let number = port.0;
    port.quarantine();
    let next = reserve_port(&[], |_| true).unwrap();
    reserved_ports().remove(&number);
    assert_ne!(next.0, number);
}
