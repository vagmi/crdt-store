//! Server-side awareness (presence) state.
//!
//! `yrs::sync::Awareness` is not `Send` (it stores observer callbacks), so it cannot live in a
//! tokio task. The server only needs to merge and relay presence, which is a small map with
//! the same rules as y-protocols' `applyAwarenessUpdate`:
//! - an entry wins if its clock is newer;
//! - at an equal clock, a removal (`null` state) wins over a present state.

use std::{collections::HashMap, sync::Arc};

use yrs::{
    ClientID,
    sync::{AwarenessUpdate, awareness::AwarenessUpdateEntry},
};

const NULL: &str = "null";

#[derive(Default)]
pub struct Presence {
    /// Removed clients stay, with state `null`, so stale updates for them lose on clock.
    states: HashMap<ClientID, AwarenessUpdateEntry>,
}

impl Presence {
    /// Merges `update`. Returns the accepted entries as `(client, present)`.
    pub fn apply(&mut self, update: &AwarenessUpdate) -> Vec<(ClientID, bool)> {
        let mut changed = Vec::new();
        for (&id, entry) in &update.clients {
            let removal = &*entry.json == NULL;
            let accept = match self.states.get(&id) {
                None => true,
                Some(cur) => {
                    cur.clock < entry.clock
                        || (cur.clock == entry.clock && removal && &*cur.json != NULL)
                }
            };
            if accept {
                self.states.insert(id, entry.clone());
                changed.push((id, !removal));
            }
        }
        changed
    }

    /// Every present client, for a newly joined connection.
    pub fn snapshot(&self) -> AwarenessUpdate {
        AwarenessUpdate {
            clients: self
                .states
                .iter()
                .filter(|(_, e)| &*e.json != NULL)
                .map(|(id, e)| (*id, e.clone()))
                .collect(),
        }
    }

    /// Marks `ids` as gone (e.g. their connection closed) and returns the update announcing
    /// it, or `None` if none of them were present.
    pub fn remove(&mut self, ids: impl IntoIterator<Item = ClientID>) -> Option<AwarenessUpdate> {
        let mut clients = HashMap::new();
        for id in ids {
            if let Some(e) = self.states.get_mut(&id)
                && &*e.json != NULL
            {
                e.clock += 1;
                e.json = Arc::from(NULL);
                clients.insert(id, e.clone());
            }
        }
        (!clients.is_empty()).then_some(AwarenessUpdate { clients })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(entries: &[(u64, u32, &str)]) -> AwarenessUpdate {
        AwarenessUpdate {
            clients: entries
                .iter()
                .map(|&(id, clock, json)| {
                    (
                        ClientID::new(id),
                        AwarenessUpdateEntry {
                            clock,
                            json: Arc::from(json),
                        },
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn newer_clock_wins_and_removal_wins_ties() {
        let mut p = Presence::default();
        let a = ClientID::new(1);
        assert_eq!(p.apply(&update(&[(1, 1, r#"{"n":"a"}"#)])), [(a, true)]);
        assert!(
            p.apply(&update(&[(1, 1, r#"{"n":"b"}"#)])).is_empty(),
            "same clock, not a removal"
        );
        assert!(
            p.apply(&update(&[(1, 0, r#"{"n":"old"}"#)])).is_empty(),
            "older clock"
        );
        assert_eq!(
            p.apply(&update(&[(1, 1, "null")])),
            [(a, false)],
            "removal wins tie"
        );
        assert!(p.snapshot().clients.is_empty());
        assert_eq!(p.apply(&update(&[(1, 2, r#"{"n":"back"}"#)])), [(a, true)]);
    }

    #[test]
    fn remove_bumps_clock() {
        let mut p = Presence::default();
        p.apply(&update(&[(1, 5, "{}"), (2, 1, "{}")]));
        let gone = p.remove([ClientID::new(1), ClientID::new(9)]).unwrap();
        let e = &gone.clients[&ClientID::new(1)];
        assert_eq!((e.clock, &*e.json), (6, "null"));
        assert_eq!(gone.clients.len(), 1);
        assert!(p.remove([ClientID::new(1)]).is_none(), "already gone");
        assert_eq!(p.snapshot().clients.len(), 1);
    }
}
