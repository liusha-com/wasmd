//! Internal ownership and allocation-order evidence not visible through exports.
use super::*;

#[test]
fn map_partial_resource_move_rolls_back_and_drops_payload_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Probe(Arc<AtomicUsize>);
    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let engine = Engine::default();
    let component = engine.compile_component(wasmd_text::encode(
        "(component (type $r (resource (rep i32))) (type $o (own $r)) (type $m (map u32 $o)))"
    ).unwrap()).unwrap();
    let context = TypeContext::new(&component, &[]).unwrap();
    let table = ComponentResourceTable::default();
    context.initialize_nominals(&table, &[]).unwrap();
    let dropped = Arc::new(AtomicUsize::new(0));
    let token = table
        .new_host_transfer(0, HostResourcePayload(Arc::new(Probe(dropped.clone()))))
        .unwrap();
    let guest = table.import_guest_handle(0, token, true).unwrap();
    let value = CanonicalValue::Map(vec![
        (CanonicalValue::U32(1), CanonicalValue::Own(guest)),
        (CanonicalValue::U32(2), CanonicalValue::Own(0x00ff_ffff)),
    ]);
    assert!(
        transfer_resource_value(
            &context,
            &table,
            WitType::Id(WitTypeId(2)),
            &value,
            ResourceTransferDirection::GuestToComponent
        )
        .is_err()
    );
    assert!(table.universe.0.lock().unwrap().transfers.is_empty());
    assert_eq!(dropped.load(Ordering::SeqCst), 0);
    drop(table.remove_owned_guest_object(0, guest, false).unwrap());
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[test]
fn map_store_enforces_budget_even_without_public_argument_validation() {
    let engine = Engine::default();
    let component = engine
        .compile_component(wasmd_text::encode("(component)").unwrap())
        .unwrap();
    let context = TypeContext::new(&component, &[]).unwrap();
    let options = AdapterOptions {
        config: CanonicalAbiConfig {
            max_list_elements: 1,
            ..CanonicalAbiConfig::default()
        },
        memory: None,
        realloc: None,
        post_return: None,
        callback: None,
        waitables: std::sync::Weak::new(),
        futures: std::sync::Weak::new(),
        streams: std::sync::Weak::new(),
    };
    let values = vec![(CanonicalValue::Bool(true), CanonicalValue::U8(1)); 2];
    let error = store_map(
        &context,
        &options,
        &mut engine.new_store(),
        WitType::Bool,
        WitType::U8,
        &values,
    )
    .unwrap_err();
    assert!(error.to_string().contains("element limit"));
}

#[test]
fn map_borrow_loans_hold_owner_until_pending_work_is_dropped() {
    let engine = Engine::default();
    let component = engine.compile_component(wasmd_text::encode(
        "(component (type $r (resource (rep i32))) (type $b (borrow $r)) (type $m (map u32 $b)))"
    ).unwrap()).unwrap();
    let context = TypeContext::new(&component, &[]).unwrap();
    let table = ComponentResourceTable::default();
    context.initialize_nominals(&table, &[]).unwrap();
    let owner = table.insert_owned(0, 42).unwrap();
    let guest = table
        .expose_guest_resource(handle_index(owner).unwrap())
        .unwrap();
    let map = CanonicalValue::Map(vec![(
        CanonicalValue::U32(7),
        CanonicalValue::Borrow(guest),
    )]);
    let transferred = transfer_resource_value(
        &context,
        &table,
        WitType::Id(WitTypeId(2)),
        &map,
        ResourceTransferDirection::GuestToComponent,
    )
    .unwrap();
    let loans = table
        .collect_loans(std::slice::from_ref(&transferred))
        .unwrap();
    let CanonicalValue::Map(entries) = transferred else {
        panic!("map")
    };
    let CanonicalValue::Borrow(token) = entries[0].1 else {
        panic!("borrow")
    };
    drop(table.universe.import(token).unwrap());
    assert!(table.remove_owned(0, owner).is_err());
    drop(loans);
    assert!(table.lock().unwrap().transient_borrows.is_empty());
    assert_eq!(table.remove_owned(0, owner).unwrap(), 42);
}

#[test]
fn map_byte_budget_and_host_capacity_errors_are_fallible() {
    assert_eq!(
        sequence_byte_length(1, (1 << 28) - 1).unwrap(),
        (1 << 28) - 1
    );
    assert!(sequence_byte_length(1, 1 << 28).is_err());
    assert!(sequence_byte_length(16, 1 << 60).is_err());
    assert!(reserve_sequence::<CanonicalValue>(u64::MAX).is_err());
}
