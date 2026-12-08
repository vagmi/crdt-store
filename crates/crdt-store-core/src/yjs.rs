//! Helpers over yrs: validating incoming updates and folding updates into snapshots.

use yrs::{
    Doc, ReadTxn, StateVector, Transact, Update, updates::decoder::Decode, updates::encoder::Encode,
};

#[derive(Debug, thiserror::Error)]
#[error("invalid yjs update: {0}")]
pub struct InvalidUpdate(pub String);

/// Checks that `bytes` decodes as a Yjs v1 update. Run on every update before it is stored,
/// so the log never contains something that would fail to load later.
pub fn validate_update(bytes: &[u8]) -> Result<(), InvalidUpdate> {
    Update::decode_v1(bytes)
        .map(|_| ())
        .map_err(|e| InvalidUpdate(e.to_string()))
}

/// Full doc state plus its state vector, both v1-encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub state: Vec<u8>,
    pub state_vector: Vec<u8>,
}

/// Builds a doc from an optional base state followed by updates, in order.
///
/// Updates whose dependencies are missing stay pending inside the doc rather than failing;
/// `encode_state_as_update_v1` includes pending data, so nothing is lost by folding them.
///
/// Works around a yrs 0.28 bug: when updates are applied one at a time, a pending update can
/// stay stuck even after all its dependencies have arrived (the visible doc then lacks
/// content that is nonetheless in its encoded state). Re-encoding and decoding into a fresh
/// doc integrates it, so we do that while pending data remains and it makes progress.
pub fn build_doc<'a>(
    base: Option<&'a [u8]>,
    updates: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Doc, InvalidUpdate> {
    let mut doc = Doc::new();
    {
        let mut txn = doc.transact_mut();
        for bytes in base.into_iter().chain(updates) {
            apply(&mut txn, bytes)?;
        }
    }

    // Each round either integrates something (state vector grows) or stops. Bounded anyway.
    for _ in 0..8 {
        if !doc.transact().has_missing_updates() {
            break;
        }
        let (state, sv) = {
            let txn = doc.transact();
            (
                txn.encode_state_as_update_v1(&StateVector::default()),
                txn.state_vector(),
            )
        };
        let fresh = Doc::new();
        apply(&mut fresh.transact_mut(), &state)?;
        let progressed = fresh.transact().state_vector() != sv;
        doc = fresh;
        if !progressed {
            break;
        }
    }
    Ok(doc)
}

fn apply(txn: &mut yrs::TransactionMut<'_>, bytes: &[u8]) -> Result<(), InvalidUpdate> {
    let update = Update::decode_v1(bytes).map_err(|e| InvalidUpdate(e.to_string()))?;
    txn.apply_update(update)
        .map_err(|e| InvalidUpdate(e.to_string()))
}

/// Folds a base state and updates into one snapshot. Going through a real `Doc` (rather than
/// `merge_updates_v1`) lets yrs garbage-collect deleted content, so snapshots stay compact.
pub fn fold<'a>(
    base: Option<&'a [u8]>,
    updates: impl IntoIterator<Item = &'a [u8]>,
) -> Result<Snapshot, InvalidUpdate> {
    let doc = build_doc(base, updates)?;
    Ok(snapshot_of(&doc))
}

pub fn snapshot_of(doc: &Doc) -> Snapshot {
    let txn = doc.transact();
    Snapshot {
        state: txn.encode_state_as_update_v1(&StateVector::default()),
        state_vector: txn.state_vector().encode_v1(),
    }
}
