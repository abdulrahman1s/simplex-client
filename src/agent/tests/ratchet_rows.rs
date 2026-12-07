//! A connection's ratchet in two rows (`records/ratchet_rows.rs`): a one-row ratchet stored before 0.7.0 is split when it loads, a message rewrites only the hot row, and deleting the connection takes both.
use super::support::{connect, rig};
use crate::agent::records::{Batch, NS, load_ratchet, ratchet_kem_key, ratchet_key};
use crate::ratchet::Ratchet;
use crate::store::Op;

#[test]
fn a_one_row_ratchet_loads_and_is_stored_in_two_rows_from_then_on() {
    let r = rig();
    let (mut a, mut b) = (r.node("a"), r.node("b"));
    let (ca, _) = connect(&mut a, &mut b, true, false);
    let rc = a.agent.conn(ca).unwrap().ratchet.clone().unwrap();
    // As 0.6.x stored it: the whole ratchet in one row.
    let old = vec![
        Op::Put {
            ns: NS,
            key: ratchet_key(ca),
            value: rc.to_stored().unwrap().to_vec(),
        },
        Op::Delete {
            ns: NS,
            key: ratchet_kem_key(ca),
        },
    ];
    Batch(old).apply(&mut a.store).unwrap();
    assert_eq!(load_ratchet(&mut a.store, ca).unwrap().unwrap(), rc);
    let hot = a.store.get(NS, &ratchet_key(ca)).unwrap().unwrap();
    assert!(!Ratchet::is_one_row(&hot));
    assert!(a.store.get(NS, &ratchet_kem_key(ca)).unwrap().is_some());
    assert_eq!(load_ratchet(&mut a.store, ca).unwrap().unwrap(), rc);
}

#[test]
fn a_save_writes_the_kem_row_only_when_it_changed_and_deleting_takes_both_rows() {
    let r = rig();
    let (mut a, mut b) = (r.node("a"), r.node("b"));
    let (ca, _) = connect(&mut a, &mut b, true, false);
    let rc = a.agent.conn(ca).unwrap().ratchet.clone().unwrap();
    let mut same = Batch::default();
    same.ratchet(ca, &rc, Some(&rc)).unwrap();
    assert_eq!(same.0.len(), 1, "the hot row alone");
    let mut first = Batch::default();
    first.ratchet(ca, &rc, None).unwrap();
    assert_eq!(first.0.len(), 2, "both rows, in one batch");
    a.agent.delete(&mut a.store, ca, false).unwrap();
    assert!(a.store.get(NS, &ratchet_key(ca)).unwrap().is_none());
    assert!(a.store.get(NS, &ratchet_kem_key(ca)).unwrap().is_none());
}
